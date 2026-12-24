// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The rows of a game's profile as the launcher hands them to the host: `;` between rows, `,` between a row's fields.

use std::ffi::{CStr, c_char};

/// The bytes of a C string; none for NULL.
///
/// # Safety
/// `s` is NULL or a C string that lives and stays unchanged as long as the result.
pub(crate) unsafe fn c_bytes<'a>(s: *const c_char) -> &'a [u8] {
    if s.is_null() {
        return &[];
    }
    // SAFETY: a C string, by the contract above.
    unsafe { CStr::from_ptr(s) }.to_bytes()
}

/// The rows of `spec`; an empty one is skipped.
pub(crate) fn rows(spec: &[u8]) -> impl Iterator<Item = &[u8]> {
    spec.split(|&b| b == b';').filter(|row| !row.is_empty())
}

/// The fields of a row that has exactly `N` of them, empty ones included.
pub(crate) fn fields<const N: usize>(row: &[u8]) -> Option<[&[u8]; N]> {
    let mut all = row.split(|&b| b == b',');
    let mut out: [&[u8]; N] = [&[]; N];
    for field in &mut out {
        *field = all.next()?;
    }
    all.next().is_none().then_some(out)
}

/// `0x` and hex digits, in 64 bits.
pub(crate) fn hex(s: &[u8]) -> Option<u64> {
    let digits = s.strip_prefix(b"0x").filter(|d| !d.is_empty())?;
    digits.iter().try_fold(0u64, |v, &b| {
        let digit = (b as char).to_digit(16)?;
        (v >> 60 == 0).then_some(v << 4 | u64::from(digit))
    })
}

/// Whether `s` holds lower-case hex digits only, as a build ID does.
pub(crate) fn lower_hex(s: &[u8]) -> bool {
    s.iter().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_has_exactly_its_fields() {
        assert_eq!(rows(b";a,b;;c").collect::<Vec<_>>(), [&b"a,b"[..], b"c"]);
        assert_eq!(fields::<3>(b"a,,b"), Some([&b"a"[..], b"", b"b"]));
        assert_eq!(fields::<3>(b"a,b"), None);
        assert_eq!(fields::<3>(b"a,b,c,"), None);
    }

    #[test]
    fn a_number_is_0x_and_hex_digits_in_64_bits() {
        assert_eq!(hex(b"0x1aF"), Some(0x1af));
        assert_eq!(hex(b"0x000000000000000000ffffffffffffffff"), Some(u64::MAX));
        for bad in [
            &b""[..],
            b"0x",
            b"1a",
            b"0X1",
            b"0x1g",
            b"0x 1",
            b"0x10000000000000000",
        ] {
            assert_eq!(hex(bad), None);
        }
    }
}
