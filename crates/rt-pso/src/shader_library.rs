// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Little-endian dmsh_vk.lib v1 records (engine/gfx/nvn/dmsh_abi_vk.h).
//! The host maps the file and owns the ABI compatibility table.
use std::ffi::c_char;

fn u16_at(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes(b[i..i + 2].try_into().unwrap())
}
fn u32_at(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(b[i..i + 4].try_into().unwrap())
}
fn u64_at(b: &[u8], i: usize) -> u64 {
    u64::from_le_bytes(b[i..i + 8].try_into().unwrap())
}
fn c1(e: &[u8]) -> u64 {
    u64::from(u32_at(e, 56)) << 32 | u64::from(u32_at(e, 44))
}
fn offset(m: &[u8]) -> u64 {
    u64::from(u16_at(m, 14)) << 32 | u64::from(u32_at(m, 0))
}

fn range(b: &[u8], start: u64, len: u64) -> Option<&[u8]> {
    b.get(usize::try_from(start).ok()?..)?
        .get(..usize::try_from(len).ok()?)
}
fn table(data: &[u8], at: usize, stride: u64) -> Option<&[u8]> {
    let start = u32_at(data, at + 4);
    if start % 8 != 0 {
        return None;
    }
    range(data, start.into(), u64::from(u32_at(data, at)) * stride)
}

fn check(data: &[u8]) -> Result<(), String> {
    if data.len() < 128 {
        return Err(format!("{} bytes: shorter than the header", data.len()));
    }
    if u32_at(data, 0) != 0x4b56534d {
        return Err(format!(
            "magic {:#x}, not a Vulkan shader library",
            u32_at(data, 0)
        ));
    }
    if u32_at(data, 4) != 1 {
        return Err(format!(
            "library format {}, this host reads 1",
            u32_at(data, 4)
        ));
    }
    let entries = table(data, 72, 64).ok_or("entry table out of the file")?;
    let binds = table(data, 80, 24).ok_or("binding table out of the file")?;
    let modules = table(data, 88, 16).ok_or("module table out of the file")?;
    let blob = range(data, u64_at(data, 96), u64_at(data, 104)).ok_or("blob out of the file")?;
    let mut prev = None;
    for (i, e) in entries.chunks_exact(64).enumerate() {
        let key = u64_at(e, 0);
        if prev.is_some_and(|p| key <= p) {
            return Err(format!("entry {i} (key {key:016x}) out of order"));
        }
        prev = Some(key);
        if u64::from(u32_at(e, 24)) + u64::from(u16_at(e, 28)) > (binds.len() / 24) as u64 {
            return Err(format!("entry {key:016x}: bindings past the table"));
        }
        if e[17] == 0 || u64::from(u32_at(e, 20)) + u64::from(e[17]) > (modules.len() / 16) as u64 {
            return Err(format!("entry {key:016x}: modules past the table"));
        }
        if range(blob, c1(e), u32_at(e, 48).into()).is_none() {
            return Err(format!("entry {key:016x}: c1 bytes past the blob"));
        }
        if e[16] > 7 {
            return Err(format!("entry {key:016x}: stage {}", e[16]));
        }
    }
    for (i, m) in modules.chunks_exact(16).enumerate() {
        let (size, stored) = (u32_at(m, 4), u32_at(m, 8));
        if range(blob, offset(m), stored.into()).is_none() {
            return Err(format!("module {i} past the blob"));
        }
        if m[13] > 1 {
            return Err(format!("module {i}: codec {}", m[13]));
        }
        if size & 3 != 0 || size < 20 || (m[13] == 0 && stored != size) {
            return Err(format!(
                "module {i}: {size} bytes of SPIR-V, {stored} stored"
            ));
        }
    }
    Ok(())
}

/// # Safety
/// base covers size bytes. A non-null error buffer covers cap writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_shlib_check(
    base: *const u8,
    size: usize,
    err: *mut c_char,
    cap: usize,
) -> bool {
    // SAFETY: caller supplies the mapped file extent.
    let data = if base.is_null() {
        &[][..]
    } else {
        unsafe { std::slice::from_raw_parts(base, size) }
    };
    let Err(msg) = check(data) else { return true };
    if !err.is_null() && cap != 0 {
        let n = msg.len().min(cap - 1);
        // SAFETY: at most cap bytes, including the terminator.
        unsafe {
            std::ptr::copy_nonoverlapping(msg.as_ptr(), err.cast(), n);
            err.add(n).write(0);
        }
    }
    false
}

/// # Safety
/// md points to eight digest bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_shlib_key(md: *const u8) -> u64 {
    // SAFETY: byte arrays require no alignment.
    u64::from_be_bytes(unsafe { md.cast::<[u8; 8]>().read() })
}

/// # Safety
/// p points to n contiguous 64-byte entries sorted by key.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_shlib_find(p: *const u8, n: u32, key: u64) -> *const u8 {
    // SAFETY: table extent checked at open.
    let entries = unsafe { std::slice::from_raw_parts(p.cast::<[u8; 64]>(), n as usize) };
    entries
        .binary_search_by_key(&key, |e| u64_at(e, 0))
        .map_or(std::ptr::null(), |i| entries[i].as_ptr())
}

/// # Safety
/// p points to n contiguous 16-byte module records.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_shlib_module(p: *const u8, n: u8, variant: i32) -> *const u8 {
    // SAFETY: entry's module range checked at open.
    let mods = unsafe { std::slice::from_raw_parts(p.cast::<[u8; 16]>(), n as usize) };
    mods.iter()
        .find(|m| i32::from(m[12]) == variant)
        .map_or(std::ptr::null(), |m| m.as_ptr())
}

fn mix(mut h: u64, b: &[u8]) -> u64 {
    let mut words = b.chunks_exact(8);
    for w in &mut words {
        h = (h ^ u64_at(w, 0)).wrapping_mul(0x9e3779b97f4a7c15);
        h ^= h >> 29;
    }
    for &v in words.remainder() {
        h = (h ^ u64::from(v)).wrapping_mul(1099511628211);
    }
    h
}

/// # Safety
/// e is a validated 64-byte entry. binds, modules and blob point to the
/// starts of its library's validated tables and payload.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_shlib_hash(
    e: *const u8,
    binds: *const u8,
    modules: *const u8,
    blob: *const u8,
) -> u64 {
    // SAFETY: all offsets and lengths were validated by pn_shlib_check.
    unsafe {
        let mut entry = e.cast::<[u8; 64]>().read();
        let b = std::slice::from_raw_parts(
            binds.add(u32_at(&entry, 24) as usize * 24),
            usize::from(u16_at(&entry, 28)) * 24,
        );
        let constants =
            std::slice::from_raw_parts(blob.add(c1(&entry) as usize), u32_at(&entry, 48) as usize);
        let mods = std::slice::from_raw_parts(
            modules.cast::<[u8; 16]>().add(u32_at(&entry, 20) as usize),
            usize::from(entry[17]),
        );
        entry[20..28].fill(0);
        entry[44..48].fill(0);
        entry[56..60].fill(0);
        let mut h = mix(1469598103934665603, b"DMVKPC1\0");
        h = mix(mix(mix(h, &entry), b), constants);
        for mut m in mods.iter().copied() {
            let stored =
                std::slice::from_raw_parts(blob.add(offset(&m) as usize), u32_at(&m, 8) as usize);
            m[..4].fill(0);
            m[14..].fill(0);
            h = mix(mix(h, &m), stored);
        }
        (h ^ (h >> 32)).max(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_hash_words_and_tail() {
        let h = mix(1469598103934665603, b"DMVKPC1\0");
        assert_eq!(
            mix(h, &std::array::from_fn::<_, 15, _>(|i| i as u8)),
            0x2638ef7c3a346709
        );
    }

    #[test]
    fn table_extent_and_alignment() {
        let mut data = [0u8; 128];
        data[..4].copy_from_slice(b"MSVK");
        data[4] = 1;
        assert!(check(&data).is_ok());
        for len in 0..128 {
            assert!(check(&data[..len]).is_err());
        }
        for off in [72, 80, 88] {
            data[off + 4] = 1;
            assert!(check(&data).is_err());
            data[off + 4] = 0;
            data[off..off + 4].fill(255);
            assert!(check(&data).is_err());
            data[off..off + 4].fill(0);
        }
        data[96..104].fill(255);
        data[104] = 1;
        assert!(check(&data).is_err());
    }
}
