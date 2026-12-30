// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! KTGL LINKDATA archives with a sibling index (shader_split.py linkdata_shaders).
//! Only one indexed entry has to fit the blob limit, even on a multi-GiB NUP.
use super::{
    ShaderCollector, SplitError, bad, extract_glslc_at, parallel::Batch, scan_blob_with_limit,
    u32_le, u64_le,
};
use miniz_oxide::inflate::decompress_slice_iter_to_slice;
use rayon::{ScopeFifo, prelude::*};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};

pub(super) fn index_name(path: &str) -> Option<String> {
    let name = path.rsplit('/').next()?;
    let prefix = &path[..path.len() - name.len()];
    match name {
        "DATA1.bin" => Some(format!("{prefix}DATA0.bin")),
        "LINKDATA.BIN" => Some(format!("{prefix}LINKDATA.IDX")),
        _ => Some(format!(
            "{prefix}LI_{}.IDX",
            name.strip_prefix("LD_")?.strip_suffix(".BIN")?
        )),
    }
}

pub(super) fn scan_table<R: Read + Seek>(
    reader: R,
    size: u64,
    table: &[u8],
    label: &str,
    scope: Option<&ScopeFifo<'_>>,
    out: &mut ShaderCollector,
    limit: usize,
) -> Result<(), SplitError> {
    if table.len() < 32 {
        return Err(bad(label, "truncated LINKDATA index"));
    }
    let mut queue = Batch::default();
    // Coalesce adjacent small records and their alignment gaps. Large reads
    // bypass the buffer and still land directly in the worker-owned Vec.
    let mut reader = BufReader::with_capacity(256 * 1024, reader);
    let mut pos = 0;
    for (i, row) in table.chunks_exact(32).enumerate() {
        let offset = u64_le(row, 0).unwrap();
        let plain = u64_le(row, 8).unwrap();
        if plain == 0 {
            continue;
        }
        let stored = if u64_le(row, 24) == Some(0) {
            plain
        } else {
            u64_le(row, 16).unwrap()
        };
        let name = format!("{label}#{i}");
        if stored == 0
            || offset > size
            || stored > size - offset
            || stored > limit as u64
            || plain > limit as u64
        {
            queue.flush(out, limit)?;
            return Err(bad(
                &name,
                "LINKDATA entry out of bounds or above scan limit",
            ));
        }
        let mut data = queue.input(stored as usize, out, limit)?;
        let seek = if offset >= pos && offset - pos <= reader.buffer().len() as u64 {
            reader.consume((offset - pos) as usize);
            Ok(offset)
        } else {
            reader.seek(SeekFrom::Start(offset))
        };
        if let Err(error) = seek.and_then(|_| reader.read_exact(&mut data)) {
            queue.flush(out, limit)?;
            return Err(error.into());
        }
        pos = offset + stored;
        queue.link_entry(scope, name, data, out, limit)?;
    }
    queue.flush(out, limit)
}

// Older KTGL stores 0x80-aligned raw or zlib chunks. An entry may instead
// be a plain shader package, even when it came from the same archive.
pub(super) fn expanded_size(data: &[u8]) -> Option<usize> {
    let chunk = u32_le(data, 0)? as usize;
    let count = u32_le(data, 4)? as usize;
    let total = u32_le(data, 8)? as usize;
    (chunk >= 65536
        && chunk.is_power_of_two()
        && count > 0
        && count == total.div_ceil(chunk)
        && count <= (data.len() - 12) / 4)
        .then_some(total)
}

pub(super) fn loose(rel: &str, data: &[u8]) -> bool {
    data.starts_with(b"SPKG") || (rel.ends_with(".gz") && data.starts_with(&65536u32.to_le_bytes()))
}

/// Returns candidate bytes and their offset in the decoded entry. An empty
/// result contains no shader markers. Keep the checks in sync with scan().
pub(super) fn decode_for_scan(
    data: &mut Vec<u8>,
    label: &str,
    limit: usize,
    parallel: bool,
) -> Result<(Vec<u8>, usize), SplitError> {
    let Some(total) = expanded_size(data) else {
        return Ok((std::mem::take(data), 0));
    };
    if total > limit {
        return Err(bad(label, "KTGL expansion exceeds scan limit"));
    }
    let chunk = u32_le(data, 0).unwrap() as usize;
    let count = total.div_ceil(chunk);
    let mut offset = (12 + 4 * count).next_multiple_of(128);
    // Validate every stored range before reserving the expansion. Each chunk
    // owns a disjoint output slice, including the short final chunk.
    let mut parts = Vec::with_capacity(count);
    for i in 0..count {
        let size = u32_le(data, 12 + i * 4).unwrap() as usize;
        let bytes = data
            .get(offset..offset.saturating_add(size))
            .ok_or_else(|| bad(label, "truncated KTGL chunk"))?;
        parts.push(bytes);
        offset = (offset + size).next_multiple_of(128);
    }
    let inflate = |(dst, bytes): (&mut [u8], &[u8])| {
        if bytes.len() == dst.len() {
            dst.copy_from_slice(bytes);
        } else {
            let stream = u32_le(bytes, 0)
                .and_then(|n| bytes.get(4..4usize.saturating_add(n as usize)))
                .ok_or_else(|| bad(label, "invalid KTGL chunk length"))?;
            let n = decompress_slice_iter_to_slice(dst, std::iter::once(stream), true, false)
                .map_err(|_| bad(label, "invalid KTGL zlib chunk"))?;
            if n != dst.len() {
                return Err(bad(label, "KTGL chunk decoded length mismatch"));
            }
        }
        Ok(())
    };
    let decode = |dst: &mut [u8], first: usize| -> Result<(), SplitError> {
        let src = &parts[first..first + dst.len().div_ceil(chunk)];
        if parallel && src.len() > 1 {
            // Called on the split pool. Keep the first error in archive order.
            if let Some(err) = dst
                .par_chunks_mut(chunk)
                .zip(src.par_iter().copied())
                .map(inflate)
                .find_first(Result::is_err)
            {
                err?;
            }
        } else {
            dst.chunks_mut(chunk)
                .zip(src.iter().copied())
                .try_for_each(inflate)?;
        }
        Ok(())
    };

    // Sound and other non-shader entries can expand to hundreds of MiB.
    // Reuse a chunk-aligned window. Retain the seven trailing bytes so
    // neither an eight-byte BNSH marker nor GLSLC can straddle a gap.
    let window = chunk.max(2 << 20).min(total);
    let mut out = Vec::new();
    out.try_reserve_exact(window)
        .map_err(|_| bad(label, "cannot allocate KTGL expansion"))?;
    out.resize(window, 0);
    if window == total {
        decode(&mut out, 0)?;
        return Ok((out, 0));
    }
    let mut boundary = [0u8; 14];
    let contains = |bytes: &[u8]| {
        has_archive(bytes) || memchr::memmem::find(bytes, &super::GLSLC_MAGIC).is_some()
    };
    for start in (0..total).step_by(window) {
        let n = window.min(total - start);
        decode(&mut out[..n], start / chunk)?;
        let head = n.min(7);
        boundary[7..7 + head].copy_from_slice(&out[..head]);
        if contains(&out[..n]) || (start != 0 && contains(&boundary[..7 + head])) {
            // GLSLC needs only the suffix and its original file offset.
            // Include the overlap for a marker split across two windows.
            let overlap = if start == 0 { 0 } else { 7 };
            let base = start - overlap;
            out.truncate(n);
            out.try_reserve_exact(total - base - n)
                .map_err(|_| bad(label, "cannot allocate KTGL expansion"))?;
            out.resize(total - base, 0);
            if overlap != 0 {
                out.copy_within(..n, overlap);
                out[..overlap].copy_from_slice(&boundary[..overlap]);
            }
            if start + n < total {
                decode(&mut out[overlap + n..], (start + n) / chunk)?;
            }
            if base != 0 && has_archive(&out) {
                // The nested archive parser needs the entire original entry.
                out.try_reserve_exact(base)
                    .map_err(|_| bad(label, "cannot allocate KTGL expansion"))?;
                out.resize(total, 0);
                out.copy_within(overlap..total - base, start);
                decode(&mut out[..start], 0)?;
                return Ok((out, 0));
            }
            return Ok((out, base));
        }
        if n >= 7 {
            boundary[..7].copy_from_slice(&out[n - 7..n]);
        }
    }
    Ok((Vec::new(), 0))
}

pub(super) fn has_archive(data: &[u8]) -> bool {
    data.starts_with(b"SARC") || memchr::memmem::find(data, b"BNSH\0\0\0\0").is_some()
}

pub(super) fn scan(
    data: &[u8],
    base: usize,
    label: &str,
    out: &mut ShaderCollector,
    limit: usize,
) -> Result<(), SplitError> {
    out.extend(extract_glslc_at(data, label, false, base)?)?;
    if has_archive(data) {
        scan_blob_with_limit(data, label, out, limit)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw_chunks(bytes: &[u8]) -> Vec<u8> {
        let mut data = Vec::new();
        let chunk = 65536;
        for n in [chunk, bytes.len().div_ceil(chunk), bytes.len()] {
            data.extend((n as u32).to_le_bytes());
        }
        for part in bytes.chunks(chunk) {
            data.extend((part.len() as u32).to_le_bytes());
        }
        data.resize(data.len().next_multiple_of(128), 0);
        data.extend_from_slice(bytes);
        data
    }

    #[test]
    fn window_boundaries_keep_glslc_offsets_and_restore_nested_archives() {
        let window = 2 << 20;
        let mut bytes = vec![0x55; window * 2 + 3];
        let scan = |data: &[u8]| {
            decode_for_scan(&mut raw_chunks(data), "test", data.len(), false).unwrap()
        };
        assert_eq!(scan(&bytes), (vec![], 0));
        let at = window - 2;
        bytes[at..at + 4].copy_from_slice(&super::super::GLSLC_MAGIC);
        let (suffix, base) = scan(&bytes);
        assert!(base > 0 && base <= at);
        assert_eq!(suffix, bytes[base..]);
        bytes[at..at + 4].fill(0x55);
        let at = 2 * window - 5;
        bytes[at..at + 8].copy_from_slice(b"BNSH\0\0\0\0");
        assert_eq!(scan(&bytes), (bytes, 0));
    }
}
