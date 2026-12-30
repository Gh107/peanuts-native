// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Little-endian dmsh_vk.lib v1 records (engine/gfx/nvn/dmsh_abi_vk.h).
//! The replay supplies its ABI compatibility table.

#[cfg(unix)]
/// cbindgen:ignore
mod reader;
#[cfg(unix)]
pub use reader::{
    vka_shlib_advise_drop, vka_shlib_candidate_abi, vka_shlib_check_abi, vka_shlib_close,
    vka_shlib_decode, vka_shlib_entry_hash, vka_shlib_find, vka_shlib_module,
    vka_shlib_open_abi, vka_shlib_str,
};
use std::ffi::c_char;

/// A checked library image (`vka_shlib`, vka_shlib.h). The pointers borrow it.
/// cbindgen:ignore
#[repr(C)]
#[derive(Default)]
pub struct View {
    pub(crate) base: *const u8,
    pub(crate) size: usize,
    pub(crate) header: *const u8,
    pub(crate) entries: *const u8,
    pub(crate) bindings: *const u8,
    pub(crate) modules: *const u8,
    pub(crate) blob: *const u8,
    pub(crate) mapped: i32,
    pub(crate) by_abi: i32,
    pub(crate) differs: u32,
}

impl View {
    /// Its header's game: 16 bytes, zeroes behind a shorter name.
    pub fn game(&self) -> *const c_char {
        // SAFETY: a checked image has its header.
        unsafe { self.header.add(40).cast() }
    }
}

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

/// Check every table and payload range before publishing a library or replaying it.
pub fn check(data: &[u8]) -> Result<(), String> {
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
pub unsafe fn pn_shlib_check(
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
    unsafe { error(err, cap, &msg) };
    false
}

unsafe fn error(err: *mut c_char, cap: usize, msg: &str) {
    if !err.is_null() && cap != 0 {
        let n = msg.len().min(cap - 1);
        // SAFETY: at most cap bytes, including the terminator.
        unsafe {
            std::ptr::copy_nonoverlapping(msg.as_ptr(), err.cast(), n);
            err.add(n).write(0);
        }
    }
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
pub unsafe fn pn_shlib_find(p: *const u8, n: u32, key: u64) -> *const u8 {
    // SAFETY: table extent checked at open.
    let entries = unsafe { std::slice::from_raw_parts(p.cast::<[u8; 64]>(), n as usize) };
    entries
        .binary_search_by_key(&key, |e| u64_at(e, 0))
        .map_or(std::ptr::null(), |i| entries[i].as_ptr())
}

/// Count every matching entry, writing at most max keys in library order.
/// # Safety
/// entries covers count checked 64-byte records. A non-null out has room
/// for max keys and does not overlap the library.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_shlib_stage_keys(
    entries: *const u8,
    count: u32,
    stage: i32,
    out: *mut u64,
    max: i32,
) -> i32 {
    if entries.is_null() {
        return 0;
    }
    // SAFETY: the host holds the checked mapping throughout the scan.
    let rows = unsafe { std::slice::from_raw_parts(entries.cast::<[u8; 64]>(), count as usize) };
    let mut n = 0usize;
    let capacity = max.max(0) as usize;
    for e in rows {
        if i32::from(e[16]) != stage {
            continue;
        }
        if n < capacity && !out.is_null() {
            // SAFETY: n is within the caller's output capacity.
            unsafe { out.add(n).write(u64_at(e, 0)) };
        }
        n += 1;
    }
    i32::try_from(n).unwrap_or(-1)
}

#[repr(C)]
pub struct PnGmemBindings {
    pub cbuf: u64,
    pub sbuf: u64,
    pub map: u32,
}

/// Draw set binding kinds and offsets from dmsh_abi_vk.h.
/// # Safety
/// A non-null bindings pointer covers count checked 24-byte records.
pub unsafe fn pn_shlib_gmem_bindings(
    bindings: *const u8,
    count: u16,
    base: u32,
) -> PnGmemBindings {
    let mut result = PnGmemBindings {
        cbuf: 0,
        sbuf: 0,
        map: u32::MAX,
    };
    if bindings.is_null() {
        return result;
    }
    // SAFETY: the original library's binding span was validated at open.
    for b in unsafe { std::slice::from_raw_parts(bindings.cast::<[u8; 24]>(), count as usize) } {
        if b[4] != 0 {
            continue;
        }
        let binding = u32::from(u16_at(b, 2));
        if b[0] == 20 {
            result.map = binding;
            continue;
        }
        let bit = 1u64.checked_shl(binding.wrapping_sub(base)).unwrap_or(0);
        match b[0] {
            1 => result.cbuf |= bit,
            6 => result.sbuf |= bit,
            _ => {}
        }
    }
    result
}

#[test]
fn stage_keys_count_past_capacity() {
    let mut rows = [[0u8; 64]; 3];
    for (i, row) in rows.iter_mut().enumerate() {
        row[0] = 10 + i as u8;
        row[16] = if i == 1 { 0 } else { 5 };
    }
    let p = rows.as_ptr().cast();
    let mut out = [0, 99];
    // SAFETY: three full records and room for two keys.
    unsafe {
        assert_eq!(pn_shlib_stage_keys(p, 3, 5, out.as_mut_ptr(), 1), 2);
        assert_eq!(pn_shlib_stage_keys(p, 3, 5, out.as_mut_ptr(), -1), 2);
        assert_eq!(out, [10, 99]);
        assert_eq!(pn_shlib_stage_keys(p, 3, 5, std::ptr::null_mut(), 0), 2);
        assert_eq!(pn_shlib_stage_keys(p, 3, 5, out.as_mut_ptr(), 2), 2);
        assert_eq!(out, [10, 12]);
        assert_eq!(pn_shlib_stage_keys(p, 3, 256, out.as_mut_ptr(), 2), 0);
    }
}

#[test]
fn draw_binding_masks() {
    let mut rows = [[0u8; 24]; 7];
    for (row, (kind, binding, set)) in rows.iter_mut().zip([
        (1, 64, 0),
        (6, 127, 0),
        (20, 2, 0),
        (1, 63, 0),
        (6, 128, 0),
        (1, 67, 1),
        (20, 5, 1),
    ]) {
        row[0] = kind;
        row[2] = binding;
        row[4] = set;
    }
    // SAFETY: seven complete binding records.
    let b = unsafe { pn_shlib_gmem_bindings(rows.as_ptr().cast(), 7, 64) };
    assert_eq!((b.cbuf, b.sbuf, b.map), (1, 1 << 63, 2));
}

/// # Safety
/// p points to n contiguous 16-byte module records.
pub unsafe fn pn_shlib_module(p: *const u8, n: u8, variant: i32) -> *const u8 {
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
pub unsafe fn pn_shlib_hash(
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

/// # Safety
/// Header has passed pn_shlib_check. Optional strings are NUL-terminated.
/// compat is the host table result, or -1 when unavailable. err covers cap bytes when present.
#[allow(clippy::too_many_arguments)]
pub unsafe fn pn_shlib_match(
    header: *const u8,
    chain: *const c_char,
    vk: *const c_char,
    game: *const c_char,
    abi: *const c_char,
    compat: i32,
    err: *mut c_char,
    cap: usize,
) -> i32 {
    // SAFETY: the caller provides the checked header and optional C strings.
    let h = unsafe { std::slice::from_raw_parts(header, 128) };
    let field = |i: usize| h[i..i + 16].split(|&b| b == 0).next().unwrap();
    let requested = |p: *const c_char| {
        (!p.is_null()).then(|| unsafe { std::ffi::CStr::from_ptr(p) }.to_bytes())
    };
    let mut mode = 0;
    for (i, name, want) in [
        (8, "translator", chain),
        (24, "Vulkan", vk),
        (40, "game", game),
    ] {
        let Some(want) = requested(want) else {
            continue;
        };
        if field(i) == want {
            continue;
        }
        let actual = &h[116..128];
        if i != 40 {
            if mode != 0 {
                continue;
            }
            if requested(abi) == Some(actual) {
                mode = 1;
                continue;
            }
            if compat >= 0 {
                mode = 2;
                continue;
            }
        }
        let got = String::from_utf8_lossy(field(i));
        let want = String::from_utf8_lossy(want);
        let msg = if i == 40 {
            format!("built for game {got}, this is {want}")
        } else {
            let lib = if actual.iter().all(|b| (32..=126).contains(b)) {
                actual
            } else {
                b"none"
            };
            format!(
                "{name} chain {got}, this host has {want} (library ABI {}, this host's {})",
                String::from_utf8_lossy(lib),
                String::from_utf8_lossy(requested(abi).unwrap_or(b"not asked"))
            )
        };
        unsafe { error(err, cap, &msg) };
        return -1;
    }
    mode
}

/// Prefer native over compatible over unversioned. Keep the first on ties.
pub fn pn_shlib_prefer(mode: i32, time: i64, best: i32, modified: i64) -> bool {
    (mode.max(1), std::cmp::Reverse(time)) < (best.max(1), std::cmp::Reverse(modified))
}

#[test]
fn library_matching() {
    use std::ptr::{null, null_mut};
    let mut h = [0u8; 128];
    h[116..].copy_from_slice(b"0123456789ab");
    // SAFETY: full header, C string literals and no diagnostic buffer.
    let pick = |abi, game, compat| unsafe {
        pn_shlib_match(
            h.as_ptr(),
            c"other".as_ptr(),
            null(),
            game,
            abi,
            compat,
            null_mut(),
            0,
        )
    };
    assert_eq!(pick(null(), null(), -1), -1);
    assert_eq!(pick(c"0123456789ab".as_ptr(), null(), -1), 1);
    assert_eq!(pick(c"older".as_ptr(), null(), 0), 2);
    assert_eq!(pick(c"older".as_ptr(), c"wrong".as_ptr(), 0), -1);
}

#[test]
fn library_priority() {
    assert!(pn_shlib_prefer(0, 1, 2, 9));
    assert!(pn_shlib_prefer(2, 1, 3, 9));
    assert!(pn_shlib_prefer(1, 2, 0, 1));
    assert!(!pn_shlib_prefer(2, 9, 1, 1));
    assert!(!pn_shlib_prefer(0, 1, 1, 1));
}

/// Decode a checked module into caller-owned storage. The host supplies its linked zstd.
/// # Safety
/// m and blob belong to the checked library, dst covers the declared output size,
/// and a non-null err covers cap bytes. The decoder follows ZSTD_decompress.
pub unsafe fn pn_shlib_decode(
    m: *const u8,
    blob: *const u8,
    dst: *mut u32,
    decompress: unsafe extern "C" fn(
        *mut std::ffi::c_void,
        usize,
        *const std::ffi::c_void,
        usize,
    ) -> usize,
    err: *mut c_char,
    cap: usize,
) -> bool {
    // SAFETY: pn_shlib_check verified both sizes and the full stored range.
    let m = unsafe { std::slice::from_raw_parts(m, 16) };
    let size = u32_at(m, 4) as usize;
    let src = unsafe { blob.add(offset(m) as usize) };
    if m[13] == 0 {
        unsafe { std::ptr::copy_nonoverlapping(src, dst.cast(), size) };
    } else {
        let got = unsafe { decompress(dst.cast(), size, src.cast(), u32_at(m, 8) as usize) };
        if got != size {
            unsafe {
                error(
                    err,
                    cap,
                    if got > size {
                        "zstd: invalid frame"
                    } else {
                        "zstd: short frame"
                    },
                )
            };
            return false;
        }
    }
    // SAFETY: a successful decode wrote at least the five header words.
    let word = unsafe { dst.read() };
    if word != 0x07230203 {
        unsafe { error(err, cap, &format!("not SPIR-V (first word {word:#x})")) };
        return false;
    }
    true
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
