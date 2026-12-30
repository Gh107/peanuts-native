// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The printf conversions Rust's formatter writes differently. The log lines are read by scripts and compared between
//! versions, so a line keeps every byte it had as a C format string.

use std::fmt;

/// `%g`: six significant digits, trailing zeros dropped, an exponent below 1e-4 and from 1e6.
pub(crate) struct G(pub f64);

impl From<f32> for G {
    fn from(v: f32) -> Self {
        G(f64::from(v))
    }
}

impl fmt::Display for G {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let v = self.0;
        if !v.is_finite() {
            let sign = if v.is_sign_negative() { "-" } else { "" };
            return write!(f, "{sign}{}", if v.is_nan() { "nan" } else { "inf" });
        }
        // the exponent after rounding to six digits decides the form (999999.5 is 1e+06)
        let sci = format!("{v:.5e}");
        let (mantissa, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
        let exp: i32 = exp.parse().unwrap_or(0);
        if (-4..6).contains(&exp) {
            let digits = usize::try_from(5 - exp).unwrap_or(0);
            return f.write_str(trim(&format!("{v:.digits$}")));
        }
        let sign = if exp < 0 { '-' } else { '+' };
        write!(f, "{}e{sign}{:02}", trim(mantissa), exp.unsigned_abs())
    }
}

fn trim(s: &str) -> &str {
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.')
    } else {
        s
    }
}

/// `%#x` and `%#llx`: zero has no prefix.
pub(crate) struct Hex(pub u64);

impl fmt::Display for Hex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0 == 0 {
            f.write_str("0")
        } else {
            write!(f, "{:#x}", self.0)
        }
    }
}

/// `%p`: bionic writes a null pointer as 0x0, glibc (the desktop replay) as (nil).
pub(crate) struct Ptr(pub u64);

impl fmt::Display for Ptr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0 == 0 && cfg!(all(target_os = "linux", target_env = "gnu")) {
            f.write_str("(nil)")
        } else {
            write!(f, "{:#x}", self.0)
        }
    }
}

/// `%08x` of each word, or `%g` of each float, with a space between.
pub(super) fn words(w: &[u32]) -> String {
    join(w.iter().map(|w| format!("{w:08x}")))
}

pub(super) fn floats(w: &[u32]) -> String {
    join(w.iter().map(|w| G::from(f32::from_bits(*w)).to_string()))
}

fn join(items: impl Iterator<Item = String>) -> String {
    items.collect::<Vec<_>>().join(" ")
}

/// What `snprintf` keeps of a text in a buffer of `size` bytes.
pub(super) fn cut(s: &mut String, size: usize) {
    let mut end = s.len().min(size.saturating_sub(1));
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s.truncate(end);
}

/// `strtol(p, &end, 10)` cast to int: the value at `*at`, which moves past it (and stays when no number is there).
pub(super) fn strtol(s: &[u8], at: &mut usize) -> i32 {
    let mut i = *at;
    while s
        .get(i)
        .is_some_and(|c| c.is_ascii_whitespace() || *c == 0x0b)
    {
        i += 1;
    }
    let neg = s.get(i) == Some(&b'-');
    if neg || s.get(i) == Some(&b'+') {
        i += 1;
    }
    let first = i;
    let mut v: i64 = 0;
    while let Some(c) = s.get(i).filter(|c| c.is_ascii_digit()) {
        let d = i64::from(c - b'0');
        v = v
            .saturating_mul(10)
            .saturating_add(if neg { -d } else { d });
        i += 1;
    }
    if i > first {
        *at = i;
    }
    v as i32
}

/// Quote a readiness report field, preserving UTF-8 and escaping JSON control
/// characters. Return the length before the NUL, or room if the field was cut.
///
/// # Safety
/// A non-null input is a C string. For nonzero room, out is an exclusive
/// buffer of that many bytes, disjoint from the input.
#[cfg(any(target_os = "android", feature = "c-host", test))]
pub unsafe fn pn_vkb_json_string(
    out: *mut std::ffi::c_char,
    room: usize,
    input: *const std::ffi::c_char,
) -> usize {
    if room == 0 || out.is_null() {
        return room;
    }
    // SAFETY: the caller provides room writable bytes.
    let dst = unsafe { std::slice::from_raw_parts_mut(out.cast::<u8>(), room) };
    let bytes = if input.is_null() {
        &[][..]
    } else {
        // SAFETY: the non-null string is terminated and separate from dst.
        unsafe { std::ffi::CStr::from_ptr(input) }.to_bytes()
    };
    let mut len = 0;
    let mut emit = |part: &[u8]| {
        for &byte in part {
            if len == room {
                break;
            }
            dst[len] = byte;
            len += 1;
        }
    };
    const HEX: &[u8] = b"0123456789abcdef";
    emit(b"\"");
    for &c in bytes {
        match c {
            b'"' | b'\\' => emit(&[b'\\', c]),
            b'\n' => emit(br"\n"),
            b'\r' => emit(br"\r"),
            b'\t' => emit(br"\t"),
            0..=31 => emit(&[
                b'\\',
                b'u',
                b'0',
                b'0',
                HEX[(c >> 4) as usize],
                HEX[(c & 15) as usize],
            ]),
            _ => emit(&[c]),
        }
    }
    emit(b"\"");
    dst[len.min(room - 1)] = 0;
    len
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readiness_strings_fit_or_keep_a_terminated_prefix() {
        let input = c"a\"\\\n\r\t\x1f\xc3\xa9";
        let want = b"\"a\\\"\\\\\\n\\r\\t\\u001f\xc3\xa9\"";
        for room in 0..=want.len() + 1 {
            let mut dst = [0xa5u8; 48];
            // SAFETY: room fits in dst and the input is static.
            let n = unsafe { pn_vkb_json_string(dst.as_mut_ptr().cast(), room, input.as_ptr()) };
            assert_eq!(n, want.len().min(room));
            assert_eq!(dst[room], 0xa5);
            if room > 0 {
                assert_eq!(&dst[..room - 1], &want[..room - 1]);
                assert_eq!(dst[room - 1], 0);
            }
        }
        let mut empty = [0u8; 3];
        // SAFETY: each of the three output bytes is writable, input may be null.
        assert_eq!(
            unsafe { pn_vkb_json_string(empty.as_mut_ptr().cast(), 3, std::ptr::null()) },
            2
        );
        assert_eq!(&empty, b"\"\"\0");
    }

    #[test]
    fn g_matches_printf() {
        for (v, want) in [
            (0.0, "0"),
            (-0.0, "-0"),
            (1.0, "1"),
            (0.5, "0.5"),
            (100.0, "100"),
            (1.0 / 3.0, "0.333333"),
            (123_456.0, "123456"),
            (123_456.7, "123457"),
            (999_999.5, "1e+06"),
            (1_234_567.0, "1.23457e+06"),
            (0.0001, "0.0001"),
            (0.000_099_999, "9.9999e-05"),
            (1e-10, "1e-10"),
            (-2.5e100, "-2.5e+100"),
            (f64::INFINITY, "inf"),
            (f64::NEG_INFINITY, "-inf"),
            (f64::NAN, "nan"),
            (-f64::NAN, "-nan"),
        ] {
            assert_eq!(G(v).to_string(), want, "{v:?}");
        }
        assert_eq!(G::from(0.1f32).to_string(), "0.1");
        assert_eq!(G::from(f32::MAX).to_string(), "3.40282e+38");
    }

    #[test]
    fn hash_x_has_no_prefix_for_zero() {
        assert_eq!(Hex(0).to_string(), "0");
        assert_eq!(Hex(0xAB).to_string(), "0xab");
    }

    #[test]
    fn cut_keeps_what_snprintf_keeps() {
        let mut s = "abcdef".to_string();
        cut(&mut s, 4);
        assert_eq!(s, "abc");
        cut(&mut s, 100);
        assert_eq!(s, "abc");
        let mut e = "a\u{e9}".to_string();
        cut(&mut e, 3);
        assert_eq!(e, "a");
    }

    #[test]
    fn strtol_reads_as_c_does() {
        let s = b" -12,+3:x99999999999999999999";
        let mut at = 0;
        assert_eq!((strtol(s, &mut at), at), (-12, 4));
        at = 5;
        assert_eq!((strtol(s, &mut at), at), (3, 7));
        at = 8;
        assert_eq!((strtol(s, &mut at), at), (0, 8), "no number: not moved");
        at = 9;
        assert_eq!(strtol(s, &mut at), i64::MAX as i32);
        assert_eq!(at, s.len());
    }
}
