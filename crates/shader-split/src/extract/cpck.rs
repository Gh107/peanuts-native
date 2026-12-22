// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! CPCK v10 shader caches. Other CPCK files can be unrelated lookup tables.
use super::{
    ExtractedShader, GFX_MAGIC, ShaderCollector, ShaderStage, SplitError, bad, check_shader,
    sph_stage, u32_le,
};
use std::collections::BTreeMap;

fn corrupt(label: &str, reason: &'static str) -> SplitError {
    SplitError::InvalidCpck {
        label: label.into(),
        reason,
    }
}

fn decode(data: &[u8], limit: usize) -> Option<Vec<u8>> {
    let size = u32_le(data, 0)? as usize;
    let mut input = data[4..].iter().copied();
    if size == 0 || size > limit || size > input.len().saturating_mul(18) {
        return None;
    }
    let mut ring = [0u8; 4096];
    ring[..4078].fill(b' ');
    let mut out = Vec::with_capacity(size);
    while out.len() < size {
        let flags = input.next()?;
        for bit in 0..8 {
            if out.len() == size {
                break;
            }
            let low = input.next()?;
            let (start, count) = if flags & (1 << bit) != 0 {
                (None, 1)
            } else {
                let high = input.next()? as usize;
                (Some(low as usize | (high & 0xf0) << 4), (high & 15) + 3)
            };
            if count > size - out.len() {
                return None;
            }
            for i in 0..count {
                let byte = start.map_or(low, |s| ring[(s + i) & 4095]);
                ring[(4078 + out.len()) & 4095] = byte;
                out.push(byte);
            }
        }
    }
    input.next().is_none().then_some(out)
}

fn stage(data: &[u8], label: &str) -> Result<ExtractedShader, SplitError> {
    let expected = match data.get(1) {
        Some(0) => ShaderStage::Vs,
        Some(1) => ShaderStage::Ps,
        _ => return Err(corrupt(label, "invalid CPCK stage")),
    };
    let mut found = None;
    for (at, magic) in data.windows(4).enumerate().skip(0x62) {
        if magic != GFX_MAGIC {
            continue;
        }
        let desc = &data[at - 0x60..];
        let len = u32_le(desc, 0x54).unwrap() as usize;
        if len < 0x90 || len > desc.len() - 0x60 {
            continue;
        }
        let offset = 0x60 + len;
        let Some(ctl) = desc.get(offset..offset + 0x880) else {
            continue;
        };
        let code = &desc[0x60..offset];
        if u32_le(desc, 0x10) != Some((offset + 0x880) as u32)
            || u32_le(desc, 0x58) != Some(0x880)
            || u32_le(desc, 0x5c) != Some(offset as u32)
            || u32_le(ctl, 0x20) != Some(0x880)
            || u32_le(ctl, 0x704) != Some(len as u32)
            || sph_stage(code) != Some(expected)
            || check_shader(expected, ctl, code).is_some()
        {
            continue;
        }
        if found.replace((ctl, code)).is_some() {
            return Err(corrupt(label, "ambiguous CPCK stage"));
        }
    }
    let (ctl, code) = found.ok_or_else(|| corrupt(label, "missing CPCK stage"))?;
    Ok(ExtractedShader {
        source: label.into(),
        stage: expected,
        ctl: ctl.to_vec(),
        code: code.to_vec(),
    })
}

pub(super) fn scan(
    data: &[u8],
    label: &str,
    out: &mut ShaderCollector,
    limit: usize,
    budget: &mut usize,
) -> Result<(), SplitError> {
    let invalid = || corrupt(label, "invalid CPCK v10 directory");
    let dir = u32_le(data, 12).ok_or_else(invalid)? as usize;
    let table = data.get(dir..).ok_or_else(invalid)?;
    if dir < 16
        || u32_le(data, 4) != Some(10)
        || table.len() % 12 != 0
        || u32_le(data, 8) != Some((table.len() / 12) as u32)
    {
        return Err(invalid());
    }
    let mut entries = BTreeMap::new();
    for row in table.chunks_exact(12) {
        let packed = u32_le(row, 4).unwrap();
        let at = u32_le(row, 8).unwrap() as usize;
        if entries.insert(at, packed).is_some_and(|old| old != packed) {
            return Err(invalid());
        }
    }
    let mut stages = Vec::new();
    let mut end = 16;
    for (at, packed) in entries {
        let size = (packed & 0xffffff) as usize;
        if at < end || at >= dir || size == 0 || size > dir - at {
            return Err(invalid());
        }
        end = at + size;
        match packed >> 24 {
            0x20 => continue,
            0x0c | 0x8c => (),
            _ => return Err(invalid()),
        }
        let name = format!("{label}#CPCK@{at:#x}");
        let input = &data[at..end];
        let size = u32_le(input, 0).ok_or_else(invalid)? as usize;
        if size > limit.min(*budget) {
            return Err(bad(&name, "CPCK exceeds scan budget"));
        }
        *budget -= size;
        let bytes =
            decode(input, size).ok_or_else(|| corrupt(&name, "invalid CPCK LZSS stream"))?;
        stages.push(stage(&bytes, &name)?);
    }
    out.extend(stages)?;
    Ok(())
}

#[test]
fn lzss_exact_and_overlapping() {
    let mut data = vec![7, 0, 0, 0, 1, b'x', 0xee, 0xf3];
    assert_eq!(decode(&data, 7).unwrap(), b"xxxxxxx");
    assert!(decode(&data, 6).is_none());
    data.push(0);
    assert!(decode(&data, 7).is_none());
    assert_eq!(decode(&[3, 0, 0, 0, 0, 0, 0], 3).unwrap(), b"   ");
    assert!(decode(&[2, 0, 0, 0, 0, 0, 0], 3).is_none());
}
