// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Raw blocks for the archive reader and the standalone importer.
use core::mem::MaybeUninit;

#[derive(Debug, PartialEq)]
pub(crate) enum Error {
    Truncated(usize),
    Overflow,
    Invalid(&'static str),
}

fn length(src: &mut &[u8], mut n: usize) -> Result<usize, Error> {
    if n == 15 {
        loop {
            let (byte, rest) = src
                .split_first()
                .ok_or(Error::Invalid("truncated LZ4 length varint"))?;
            *src = rest;
            n = n.checked_add(usize::from(*byte)).ok_or(Error::Overflow)?;
            if *byte != 255 {
                break;
            }
        }
    }
    Ok(n)
}

pub(crate) fn decode(src: &[u8], out: &mut [MaybeUninit<u8>]) -> Result<usize, Error> {
    decode_after(src, out, 0)
}

/// Linked frame blocks may refer back to the already decoded prefix.
/// Returns the new end, including the prefix. Copying never reads bytes as initialized u8.
pub(crate) fn decode_after(
    mut src: &[u8],
    out: &mut [MaybeUninit<u8>],
    mut pos: usize,
) -> Result<usize, Error> {
    if pos > out.len() {
        return Err(Error::Invalid("LZ4 history exceeds output size"));
    }
    while let Some((&token, rest)) = src.split_first() {
        src = rest;
        let n = length(&mut src, usize::from(token >> 4))?;
        let (bytes, rest) = src
            .split_at_checked(n)
            .ok_or(Error::Truncated(n.saturating_sub(src.len())))?;
        for (d, b) in out
            .get_mut(pos..)
            .and_then(|tail| tail.get_mut(..n))
            .ok_or(Error::Invalid("literals exceed output size"))?
            .iter_mut()
            .zip(bytes)
        {
            d.write(*b);
        }
        pos += n;
        if rest.is_empty() {
            break;
        }
        let (offset, rest) = rest
            .split_first_chunk::<2>()
            .ok_or(Error::Invalid("truncated match offset"))?;
        src = rest;
        let offset = usize::from(u16::from_le_bytes(*offset));
        if offset == 0 || offset > pos {
            return Err(Error::Invalid("invalid match offset"));
        }
        let n = length(&mut src, usize::from(token & 15))?
            .checked_add(4)
            .ok_or(Error::Overflow)?;
        let end = pos.checked_add(n).ok_or(Error::Overflow)?;
        if end > out.len() {
            return Err(Error::Invalid("match exceeds output size"));
        }
        let start = pos - offset;
        // Copy only initialized bytes, doubling the available pattern on overlap.
        while pos < end {
            let len = (pos - start).min(end - pos);
            let (written, remaining) = out.split_at_mut_checked(pos).ok_or(Error::Overflow)?;
            let from = written.get(start..start + len).ok_or(Error::Overflow)?;
            for (d, b) in remaining
                .get_mut(..len)
                .ok_or(Error::Overflow)?
                .iter_mut()
                .zip(from)
            {
                *d = *b;
            }
            pos += len;
        }
    }
    Ok(pos)
}
