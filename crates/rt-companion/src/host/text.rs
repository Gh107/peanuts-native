// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Text in buffers of a fixed size, and the numbers in the files a developer writes, as C's library reads them.

use std::ffi::{CStr, c_char, c_int};
use std::fmt::{self, Write};

/// A C string of at most `N` - 1 bytes. What does not fit is left out. It allocates nothing: the values are written on the
/// thread that presents.
#[derive(Clone, Copy)]
pub struct Text<const N: usize> {
    bytes: [u8; N],
    len: usize,
}

impl<const N: usize> Text<N> {
    pub const fn new() -> Self {
        Self {
            bytes: [0; N],
            len: 0,
        }
    }

    /// Fails to compile when it does not fit.
    pub const fn literal(text: &[u8]) -> Self {
        let mut out = Self::new();
        while out.len < text.len() {
            out.bytes[out.len] = text[out.len];
            out.len += 1;
        }
        assert!(out.len < N);
        out
    }

    pub fn of(text: fmt::Arguments) -> Self {
        let mut out = Self::new();
        out.add(text);
        out
    }

    pub fn from_bytes(text: &[u8]) -> Self {
        let mut out = Self::new();
        out.push(text);
        out
    }

    pub fn clear(&mut self) {
        self.len = 0;
        self.bytes[0] = 0;
    }

    pub fn push(&mut self, text: &[u8]) {
        let n = text.len().min(N - 1 - self.len);
        self.bytes[self.len..][..n].copy_from_slice(&text[..n]);
        self.len += n;
        self.bytes[self.len] = 0;
    }

    pub fn add(&mut self, text: fmt::Arguments) {
        let _ = self.write_fmt(text); // never fails
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }

    pub fn c_str(&self) -> &CStr {
        CStr::from_bytes_until_nul(&self.bytes).unwrap_or_default()
    }
}

impl<const N: usize> Write for Text<N> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.push(text.as_bytes());
        Ok(())
    }
}

/// The lines of a file as `fgets` hands them out to a buffer of `size` bytes: a longer one in pieces. Each ends at its first 0.
pub fn lines(file: &[u8], size: usize) -> impl Iterator<Item = &[u8]> {
    file.split_inclusive(|b| *b == b'\n')
        .flat_map(move |line| line.chunks(size - 1))
        .map(until_nul)
}

pub fn until_nul(text: &[u8]) -> &[u8] {
    text.split(|b| *b == 0).next().unwrap_or_default()
}

/// `isspace`
pub fn is_space(b: &u8) -> bool {
    matches!(b, b' ' | b'\t'..=b'\r')
}

/// `strstr`
pub fn find(text: &[u8], part: &[u8]) -> Option<usize> {
    text.windows(part.len()).position(|at| at == part)
}

fn terminated(text: &[u8]) -> Text<512> {
    Text::from_bytes(until_nul(text))
}

/// `strtoull`
pub fn unsigned(text: &[u8], base: c_int) -> u64 {
    // SAFETY: a C string.
    unsafe {
        libc::strtoull(
            terminated(text).c_str().as_ptr(),
            std::ptr::null_mut(),
            base,
        )
    }
}

/// `strtol` in base 0
pub fn signed(text: &[u8]) -> i64 {
    // SAFETY: a C string.
    unsafe { libc::strtoll(terminated(text).c_str().as_ptr(), std::ptr::null_mut(), 0) }
}

/// `strtof`
pub fn float(text: &[u8]) -> f32 {
    // SAFETY: a C string.
    unsafe { libc::strtof(terminated(text).c_str().as_ptr(), std::ptr::null_mut()) }
}

/// `%g`
pub fn general(value: f64) -> Text<32> {
    let mut out = [0u8; 32];
    // SAFETY: snprintf ends the text inside the buffer.
    unsafe {
        libc::snprintf(
            out.as_mut_ptr().cast::<c_char>(),
            out.len(),
            c"%g".as_ptr(),
            value,
        )
    };
    Text::from_bytes(until_nul(&out))
}

/// The leading digits of a hexadecimal number, with or without 0x, and what follows them.
pub fn hex(text: &[u8]) -> Option<(u64, &[u8])> {
    let text = text.strip_prefix(b"0x").unwrap_or(text);
    let digits = text.iter().take_while(|b| b.is_ascii_hexdigit()).count();
    let value = text[..digits].iter().fold(0u64, |n, b| {
        n << 4 | u64::from((*b as char).to_digit(16).unwrap_or(0))
    });
    (digits != 0).then_some((value, &text[digits..]))
}
