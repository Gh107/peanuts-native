// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Single-disk ZIP32. Walk the central directory and read one member at a time.
use super::{ShaderCollector, SplitError, bad, scan_blob_inner};
use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom};

fn short(b: &[u8], at: usize) -> usize {
    u16::from_le_bytes([b[at], b[at + 1]]) as usize
}
fn word(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

fn member(
    r: &mut (impl Read + Seek),
    entry: &[u8; 46],
    name: &[u8],
    dir: u64,
    ranges: &mut BTreeMap<u64, u64>,
    label: &str,
) -> Result<Option<Vec<u8>>, SplitError> {
    let invalid = || bad(label, "invalid or unsupported ZIP member");
    let at = word(entry, 42) as u64;
    let packed = word(entry, 20) as usize;
    let len = word(entry, 24) as usize;
    if short(entry, 8) & 1 != 0 || short(entry, 34) != 0 || at + 30 > dir {
        return Err(invalid());
    }
    r.seek(SeekFrom::Start(at))?;
    let mut header = [0; 30];
    r.read_exact(&mut header)?;
    if &header[..4] != b"PK\x03\x04"
        || header[6..10] != entry[8..12]
        // With a data descriptor (bit 3), only the directory has final sizes and CRC.
        || (header[6] & 8 == 0 && header[14..26] != entry[16..28])
        || short(&header, 26) != name.len()
    {
        return Err(invalid());
    }
    let extra = short(&header, 28);
    let end = at + 30 + (name.len() + extra + packed) as u64;
    if end > dir
        || ranges
            .range(..end)
            .next_back()
            .is_some_and(|(_, prev)| *prev > at)
    {
        return Err(invalid());
    }
    ranges.insert(at, end);
    let mut local = vec![0; name.len()];
    r.read_exact(&mut local)?;
    let normalize = |b: &u8| if *b == b'\\' { b'/' } else { *b };
    if !local.iter().map(normalize).eq(name.iter().map(normalize)) {
        return Err(invalid());
    }
    r.seek(SeekFrom::Current(extra as i64))?;
    let mut input = vec![0; packed];
    r.read_exact(&mut input)?;
    let data = match short(entry, 10) {
        0 => input,
        8 => match miniz_oxide::inflate::decompress_to_vec_with_limit(&input, len) {
            Ok(data) => data,
            Err(_) => return Ok(None),
        },
        _ => return Err(invalid()),
    };
    if data.len() != len || crc32fast::hash(&data) != word(entry, 16) {
        return Ok(None);
    }
    Ok(Some(data))
}

pub(super) fn scan(
    mut r: impl Read + Seek,
    total: u64,
    label: &str,
    out: &mut ShaderCollector,
    depth: usize,
    left: &mut Option<[usize; 2]>,
    limit: usize,
) -> Result<(), SplitError> {
    let invalid = || bad(label, "invalid or unsupported ZIP directory");
    let mut tail = vec![0; total.min(65535 + 22) as usize];
    r.seek(SeekFrom::Start(total - tail.len() as u64))?;
    r.read_exact(&mut tail)?;
    let i = tail
        .windows(22)
        .enumerate()
        .rev()
        .find(|(i, w)| &w[..4] == b"PK\x05\x06" && i + 22 + short(w, 20) == tail.len())
        .ok_or_else(invalid)?
        .0;
    let end = &tail[i..];
    let dir = word(end, 16) as u64;
    let stop = dir + word(end, 12) as u64;
    let count = short(end, 10);
    if word(end, 4) != 0 || short(end, 8) != count || stop != total - end.len() as u64 {
        return Err(invalid());
    }
    let mut next = dir;
    let mut ranges = BTreeMap::new();
    for _ in 0..count {
        if next + 46 > stop {
            return Err(invalid());
        }
        r.seek(SeekFrom::Start(next))?;
        let mut entry = [0; 46];
        r.read_exact(&mut entry)?;
        next += 46 + (short(&entry, 28) + short(&entry, 30) + short(&entry, 32)) as u64;
        if &entry[..4] != b"PK\x01\x02" || next > stop {
            return Err(invalid());
        }
        let mut name = vec![0; short(&entry, 28)];
        r.read_exact(&mut name)?;
        if name.ends_with(b"/") {
            continue;
        }
        let path = format!(
            "{label}/{}",
            String::from_utf8_lossy(&name).replace('\\', "/")
        );
        let size = word(&entry, 24) as usize;
        if size > left.as_ref().map_or(limit, |b| b[0].min(limit))
            || word(&entry, 20) as usize > limit
        {
            return Err(bad(&path, "ZIP member exceeds scan budget"));
        }
        match member(&mut r, &entry, &name, dir, &mut ranges, &path)? {
            Some(data) => match scan_blob_inner(&data, &path, out, depth + 1, left, limit) {
                Err(err @ SplitError::InvalidCpck { .. }) => {
                    eprintln!("[RED] {err}, skipping this cache")
                }
                other => other?,
            },
            None => {
                // Successful reads are charged in scan_blob_inner. Count failed inflates too.
                if let Some(b) = left.as_mut() {
                    b[0] -= size;
                }
                eprintln!("[RED] {path}: damaged ZIP member, skipping its shaders");
            }
        }
    }
    if next != stop {
        return Err(invalid());
    }
    Ok(())
}
