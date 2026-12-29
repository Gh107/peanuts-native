// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! UTF-8 BMP display-name sanitization shared across Peanuts Multiplayer.

/// Returns true for C0/C1 control characters, zero-width marks, line/paragraph separators,
/// BiDi override/isolate controls, and BOM.
fn is_stripped_code_point(cp: u32) -> bool {
    cp < 0x20
        || (0x7F..=0x9F).contains(&cp)
        || (0x200B..=0x200F).contains(&cp)
        || (0x2028..=0x202E).contains(&cp)
        || (0x2066..=0x2069).contains(&cp)
        || cp == 0xFEFF
}

/// Sanitizes `input` into a NUL-free UTF-8 BMP byte vector fitting within `out_cap.saturating_sub(1)` bytes.
///
/// - Stops at the first NUL byte in `input`.
/// - Accepts only valid 1- to 3-byte UTF-8 BMP code points (rejects 4-byte astral sequences,
///   stray/truncated bytes, overlong encodings, and surrogates U+D800..=U+DFFF).
/// - Drops C0/C1 controls (`< 0x20`, `0x7F..=0x9F`) and zero-width/BiDi marks
///   (`U+200B..=U+200F`, `U+2028..=U+202E`, `U+2066..=U+2069`, `U+FEFF`).
/// - Collapses repeated ASCII spaces and trims leading and trailing ASCII spaces.
/// - Never splits a multi-byte UTF-8 code point when truncating.
pub fn clean_bmp_name(input: &[u8], out_cap: usize) -> Vec<u8> {
    let max_len = out_cap.saturating_sub(1);
    if max_len == 0 {
        return Vec::new();
    }

    let len = input.iter().position(|&b| b == 0).unwrap_or(input.len());
    let bytes = &input[..len];
    let mut out = Vec::with_capacity(len.min(max_len));
    let mut pending_space = false;
    let mut i = 0;

    while i < len {
        let b0 = bytes[i];
        let (seq_len, cp) = if b0 < 0x80 {
            (1usize, u32::from(b0))
        } else if (0xC2..=0xDF).contains(&b0) {
            if i + 1 >= len {
                i += 1;
                continue;
            }
            let b1 = bytes[i + 1];
            if !(0x80..=0xBF).contains(&b1) {
                i += 1;
                continue;
            }
            (2usize, (u32::from(b0 & 0x1F) << 6) | u32::from(b1 & 0x3F))
        } else if (0xE0..=0xEF).contains(&b0) {
            if i + 2 >= len {
                i += 1;
                continue;
            }
            let b1 = bytes[i + 1];
            let b2 = bytes[i + 2];
            let b1_lo = if b0 == 0xE0 { 0xA0 } else { 0x80 };
            let b1_hi = if b0 == 0xED { 0x9F } else { 0xBF };
            if !(b1_lo..=b1_hi).contains(&b1) || !(0x80..=0xBF).contains(&b2) {
                i += 1;
                continue;
            }
            let cp =
                (u32::from(b0 & 0x0F) << 12) | (u32::from(b1 & 0x3F) << 6) | u32::from(b2 & 0x3F);
            (3usize, cp)
        } else {
            // Rejects 4-byte astral lead bytes, overlong 0xC0/0xC1, stray continuations, and >= 0xF5.
            i += 1;
            continue;
        };

        let seq = &bytes[i..i + seq_len];
        i += seq_len;

        if is_stripped_code_point(cp) {
            continue;
        }
        if cp == 0x20 {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }

        let need = seq_len + usize::from(pending_space);
        if out.len() + need > max_len {
            break;
        }
        if pending_space {
            out.push(b' ');
            pending_space = false;
        }
        out.extend_from_slice(seq);
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_ascii_german_umlauts_and_cjk_bmp() {
        assert_eq!(clean_bmp_name(b"PlayerOne", 33), b"PlayerOne");
        assert_eq!(
            clean_bmp_name("Größe äöüß ÄÖÜ".as_bytes(), 64),
            "Größe äöüß ÄÖÜ".as_bytes()
        );
        assert_eq!(
            clean_bmp_name("日本語プレイヤー".as_bytes(), 64),
            "日本語プレイヤー".as_bytes()
        );
    }

    #[test]
    fn strips_four_byte_emoji_and_invalid_utf8_sequences() {
        assert_eq!(clean_bmp_name("A😀B".as_bytes(), 33), b"AB");
        assert_eq!(clean_bmp_name("🎉🎮".as_bytes(), 33), b"");
        // Truncated 4-byte, 3-byte, and 2-byte prefixes leave following ASCII intact.
        assert_eq!(clean_bmp_name(b"\xF0\x9FA", 33), b"A");
        assert_eq!(clean_bmp_name(b"\xE4\xB8B", 33), b"B");
        assert_eq!(clean_bmp_name(b"\xC3C", 33), b"C");
        assert_eq!(clean_bmp_name(b"\x80\xBF\xFE\xFFok", 33), b"ok");
    }

    #[test]
    fn strips_overlong_encodings_and_surrogates() {
        // Overlong '/' (2-byte), overlong '/' (3-byte), overlong 4-byte, and UTF-16 surrogates.
        assert_eq!(clean_bmp_name(b"a\xC0\xAFb", 33), b"ab");
        assert_eq!(clean_bmp_name(b"a\xC1\xBFb", 33), b"ab");
        assert_eq!(clean_bmp_name(b"a\xE0\x80\xAFb", 33), b"ab");
        assert_eq!(clean_bmp_name(b"a\xF0\x80\x80\xAFb", 33), b"ab");
        assert_eq!(clean_bmp_name(b"a\xED\xA0\x80b", 33), b"ab");
        assert_eq!(clean_bmp_name(b"a\xED\xBF\xBFb", 33), b"ab");
        // Boundary valid BMP characters: U+00A2 (2-byte min non-overlong), U+0800, U+D7FF, U+E000.
        assert_eq!(
            clean_bmp_name("\u{0080}\u{00A2}\u{0800}\u{D7FF}\u{E000}".as_bytes(), 33),
            "\u{00A2}\u{0800}\u{D7FF}\u{E000}".as_bytes()
        );
    }

    #[test]
    fn strips_controls_zero_width_and_bidi_marks() {
        let mut raw = Vec::new();
        raw.extend_from_slice(b"A\x01\x09\x0A\x0D\x1F\x7F");
        raw.extend_from_slice("\u{0080}\u{009F}".as_bytes());
        for cp in [
            0x200Bu32, 0x200C, 0x200D, 0x200E, 0x200F, 0x2028, 0x2029, 0x202A, 0x202B, 0x202C,
            0x202D, 0x202E, 0x2066, 0x2067, 0x2068, 0x2069, 0xFEFF,
        ] {
            let mut buf = [0u8; 4];
            raw.extend_from_slice(char::from_u32(cp).unwrap().encode_utf8(&mut buf).as_bytes());
        }
        raw.extend_from_slice(b"B");
        assert_eq!(clean_bmp_name(&raw, 64), b"AB");
    }

    #[test]
    fn collapses_and_trims_ascii_spaces_and_stops_at_nul() {
        assert_eq!(clean_bmp_name(b"   foo   bar   ", 33), b"foo bar");
        assert_eq!(clean_bmp_name("  A \u{200B}  B  ".as_bytes(), 33), b"A B");
        assert_eq!(clean_bmp_name(b"   ", 33), b"");
        assert_eq!(clean_bmp_name(b"first\0second", 33), b"first");
    }

    #[test]
    fn respects_tight_out_cap_without_splitting_utf8() {
        assert_eq!(clean_bmp_name(b"abc", 0), b"");
        assert_eq!(clean_bmp_name(b"abc", 1), b"");
        assert_eq!(clean_bmp_name(b"abc", 2), b"a");
        // 2-byte umlaut "ä" does not fit in out_cap=2 (max 1 byte), fits in out_cap=3 (max 2 bytes).
        assert_eq!(clean_bmp_name("äx".as_bytes(), 2), b"");
        assert_eq!(clean_bmp_name("äx".as_bytes(), 3), "ä".as_bytes());
        // 3-byte CJK "日" does not fit in out_cap=3 (max 2 bytes), fits in out_cap=4 (max 3 bytes).
        assert_eq!(clean_bmp_name("日a".as_bytes(), 3), b"");
        assert_eq!(clean_bmp_name("日a".as_bytes(), 4), "日".as_bytes());
        // Space before a code point that would overflow is not emitted either.
        assert_eq!(clean_bmp_name("a 日".as_bytes(), 4), b"a");
        assert_eq!(clean_bmp_name("a 日".as_bytes(), 5), b"a");
        assert_eq!(clean_bmp_name("a 日".as_bytes(), 6), "a 日".as_bytes());
    }
}
