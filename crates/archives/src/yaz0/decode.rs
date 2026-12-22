// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Slice decoder shared with the standalone shader split accelerator.

pub enum Error {
    Eof(usize),
    Distance(usize, usize),
}

/// Decode a headerless payload. Padding is allowed and the last run may
/// extend beyond the declared output size.
/// Without a destination, validate token lengths and distances before allocating.
pub fn walk(payload: &[u8], size: usize, mut dst: Option<&mut [u8]>) -> Result<(), Error> {
    let mut src = payload.iter();
    let mut pos = 0;
    while pos < size {
        let flags = src.next().copied().ok_or(Error::Eof(pos))?;
        if flags == 0xff && size - pos >= 8 && src.len() >= 8 {
            let (literals, rest) = src.as_slice().split_at(8);
            if let Some(out) = &mut dst {
                out[pos..pos + 8].copy_from_slice(literals);
            }
            src = rest.iter();
            pos += 8;
            continue;
        }
        for bit in (0..8).rev() {
            if pos == size {
                break;
            }
            let a = src.next().copied().ok_or(Error::Eof(pos))?;
            if flags & (1 << bit) != 0 {
                if let Some(out) = &mut dst {
                    out[pos] = a;
                }
                pos += 1;
                continue;
            }
            let b = src.next().copied().ok_or(Error::Eof(pos))?;
            let distance = usize::from(u16::from_be_bytes([a & 15, b])) + 1;
            let len = match a >> 4 {
                0 => usize::from(src.next().copied().ok_or(Error::Eof(pos))?) + 18,
                n => usize::from(n) + 2,
            };
            if distance > pos {
                return Err(Error::Distance(pos, distance));
            }
            let end = pos + len.min(size - pos);
            if let Some(out) = &mut dst {
                if distance == 1 {
                    let byte = out[pos - 1];
                    out[pos..end].fill(byte);
                } else {
                    // Each copy may read the bytes produced by the previous one.
                    let start = pos - distance;
                    while pos < end {
                        let count = (pos - start).min(end - pos);
                        out.copy_within(start..start + count, pos);
                        pos += count;
                    }
                }
            }
            pos = end;
        }
    }
    Ok(())
}
