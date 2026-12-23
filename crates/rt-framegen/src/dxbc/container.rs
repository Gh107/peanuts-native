// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The container around a program: a header, a table of chunks, the program's tokens in the chunk `SHEX`.

const MAGIC: u32 = u32::from_le_bytes(*b"DXBC");
const SHEX: u32 = u32::from_le_bytes(*b"SHEX");
/// Magic, a checksum of 16 bytes, the version, the whole size, the number of chunks.
const HEADER: usize = 32;
const MAX_CHUNKS: usize = 64;
/// The largest program used here has about 14,400 words. The translation's work and its output grow with this number.
const MAX_WORDS: usize = 1 << 16;
/// The version token of a compute shader of model 5.0.
const COMPUTE_5_0: u32 = 0x0005_0050;

fn word(data: &[u8], at: usize) -> Option<u32> {
    let bytes = data.get(at..at.checked_add(4)?)?;
    Some(u32::from_le_bytes(bytes.try_into().ok()?))
}

/// The tokens of a compute shader of model 5.0, the version and the length first; None: `data` is not a whole one.
pub fn tokens(data: &[u8]) -> Option<Vec<u32>> {
    if word(data, 0)? != MAGIC || word(data, 24)? as usize != data.len() {
        return None;
    }
    let chunks = word(data, 28)? as usize;
    if chunks > MAX_CHUNKS {
        return None;
    }
    for i in 0..chunks {
        let at = word(data, HEADER + 4 * i)? as usize;
        if word(data, at)? != SHEX {
            continue;
        }
        let size = word(data, at.checked_add(4)?)? as usize;
        let start = at.checked_add(8)?;
        let body = data.get(start..start.checked_add(size)?)?;
        let words = word(body, 4)? as usize;
        if word(body, 0)? != COMPUTE_5_0 || !(2..=MAX_WORDS.min(size / 4)).contains(&words) {
            return None;
        }
        return (0..words).map(|i| word(body, 4 * i)).collect();
    }
    None
}

/// Whether `data` is a whole compute shader of model 5.0.
pub fn is_compute(data: &[u8]) -> bool {
    tokens(data).is_some()
}
