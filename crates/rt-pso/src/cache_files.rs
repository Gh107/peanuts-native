// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Vulkan cache headers, numbered parts and NXVKPW2 prewarm records.
use std::ffi::{CStr, c_char, c_void};
use std::fs::File;
use std::io::Write;

/// # Safety
/// For a file larger than 32 bytes, header and uuid must point to at least
/// 32 and 16 readable bytes respectively. Discovery only reads the prefix.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_cache_matches(
    header: *const u8,
    size: usize,
    vendor: u32,
    device: u32,
    uuid: *const u8,
) -> bool {
    if size <= 32 || header.is_null() || uuid.is_null() {
        return false;
    }
    // SAFETY: the two fixed-size prefixes are guaranteed by the caller.
    let (h, id) = unsafe { (&*header.cast::<[u8; 32]>(), &*uuid.cast::<[u8; 16]>()) };
    let length = u32::from_le_bytes([h[0], h[1], h[2], h[3]]) as usize;
    (32..=size).contains(&length)
        && h[4..8] == 1u32.to_le_bytes()
        && h[8..12] == vendor.to_le_bytes()
        && h[12..16] == device.to_le_bytes()
        && h[16..] == *id
}

/// The bytes of the pipeline cache file `path`, 0 when there is none of this driver under `limit` bytes: only its
/// header is read.
/// # Safety
/// `path` must be null or NUL-terminated and `uuid` null or 16 readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_cache_file_bytes(
    path: *const c_char,
    limit: usize,
    vendor: u32,
    device: u32,
    uuid: *const u8,
) -> usize {
    if path.is_null() {
        return 0;
    }
    // SAFETY: NUL-terminated per contract.
    let path = unsafe { CStr::from_ptr(path) }.to_string_lossy();
    let mut header = [0u8; 32];
    let Ok(mut f) = std::fs::File::open(&*path) else {
        return 0;
    };
    let size = f.metadata().map_or(0, |m| m.len() as usize);
    if size >= limit || std::io::Read::read_exact(&mut f, &mut header).is_err() {
        return 0;
    }
    // SAFETY: 32 bytes here, 16 at `uuid` per contract.
    if unsafe { pn_pso_cache_matches(header.as_ptr(), size, vendor, device, uuid) } {
        size
    } else {
        0
    }
}

/// Accept exactly the writer's .s%04u.bin suffix. Noncanonical aliases must
/// neither occupy a second slot nor change the order returned by discovery.
/// # Safety
/// suffix is a NUL-terminated byte string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_shard_index(suffix: *const c_char, limit: u32) -> i32 {
    // SAFETY: suffix points into a directory entry per contract.
    let name = unsafe { CStr::from_ptr(suffix) }.to_bytes();
    let Some(digits) = name
        .strip_prefix(b".s")
        .and_then(|s| s.strip_suffix(b".bin"))
    else {
        return -1;
    };
    if digits.len() != 4 || !digits.iter().all(u8::is_ascii_digit) {
        return -1;
    }
    let index = digits
        .iter()
        .fold(0u32, |n, b| n * 10 + u32::from(b - b'0'));
    if index < limit { index as i32 } else { -1 }
}

// pwrec followed by its eight-byte aligned graphics key. The C caller
// checks the offsets and header size against the live ABI.
fn record(input: &[u8]) -> Option<(&[u8], &[u8])> {
    let len = u32::from_le_bytes(input.get(4..8)?.try_into().ok()?) as usize;
    input.split_at_checked(48usize.checked_add(len.checked_add(7)? & !7)?)
}

fn retain_newest(
    mut input: &[u8],
    out: &mut [std::mem::MaybeUninit<u8>],
    keep: u32,
) -> Option<(usize, u32)> {
    let mut good = 0u32;
    let mut scan = input;
    while !scan.is_empty() {
        let (r, next) = record(scan)?;
        if r[1] == 0 {
            good = good.checked_add(1)?;
        }
        scan = next;
    }
    let count = if keep == 0 { good } else { good.min(keep) };
    let mut skip = good - count;
    let mut written = 0;
    while !input.is_empty() {
        let (r, next) = record(input)?;
        input = next;
        if r[1] != 0 {
            continue;
        }
        if skip > 0 {
            skip -= 1;
            continue;
        }
        for (dst, byte) in out[written..].iter_mut().zip(r) {
            dst.write(*byte);
        }
        written += r.len();
    }
    Some((written, count))
}

/// Copy the newest usable records in original order. A zero keep means unlimited.
/// # Safety
/// input and out are disjoint buffers of len bytes (input may be null for
/// zero length). written and count point to separate writable outputs.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_prewarm_save(
    input: *const u8,
    len: usize,
    keep: u32,
    out: *mut u8,
    written: *mut usize,
    count: *mut u32,
) -> bool {
    // SAFETY: caller owns the buffers under the list lock. Output from malloc
    // is uninitialized, so only write whole records into it.
    unsafe {
        let src = if len == 0 {
            &[]
        } else {
            std::slice::from_raw_parts(input, len)
        };
        let dst = std::slice::from_raw_parts_mut(out.cast::<std::mem::MaybeUninit<u8>>(), len);
        let Some((bytes, n)) = retain_newest(src, dst, keep) else {
            return false;
        };
        *written = bytes;
        *count = n;
    }
    true
}

/// `data` as the whole of the file at `path`, by way of `<path>.tmp`: on disk before it takes the old one's place, so a
/// power loss leaves no empty or torn file. `false`: the old file is as it was, and no other is left.
pub fn write_whole(path: &str, data: &[u8]) -> bool {
    let tmp = format!("{path}.tmp");
    let write = || {
        let mut f = File::create(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)
    };
    let written = write().is_ok();
    if !written {
        _ = std::fs::remove_file(&tmp);
    }
    written
}

/// [`write_whole`] of `len` bytes; null: nothing is written.
///
/// # Safety
/// `path` is a terminated string, `data` null or `len` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_write_whole(
    path: *const c_char,
    data: *const c_void,
    len: usize,
) -> bool {
    if data.is_null() {
        return false;
    }
    // SAFETY: per contract.
    let (path, data) = unsafe {
        (
            CStr::from_ptr(path),
            std::slice::from_raw_parts(data.cast::<u8>(), len),
        )
    };
    path.to_str().is_ok_and(|p| write_whole(p, data))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_write_leaves_the_old_file_and_no_other() {
        let dir = std::env::temp_dir().join(format!("write-whole-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cache.bin").to_str().unwrap().to_owned();
        let tmp = format!("{path}.tmp");
        std::fs::write(&tmp, "left by a run that was killed").unwrap();
        assert!(write_whole(&path, b"old"));
        assert!(std::fs::metadata(&tmp).is_err());
        // no temporary file can be made
        std::fs::create_dir(&tmp).unwrap();
        assert!(!write_whole(&path, b"new"));
        assert_eq!(std::fs::read(&path).unwrap(), b"old");
        std::fs::remove_dir(&tmp).unwrap();
        // a full disk
        #[cfg(target_os = "linux")]
        {
            std::os::unix::fs::symlink("/dev/full", &tmp).unwrap();
            assert!(!write_whole(&path, b"new"));
            assert_eq!(std::fs::read(&path).unwrap(), b"old");
            assert!(std::fs::symlink_metadata(&tmp).is_err());
        }
        // it cannot take the old one's place
        let taken = dir.join("taken").to_str().unwrap().to_owned();
        std::fs::create_dir_all(format!("{taken}/in use")).unwrap();
        assert!(!write_whole(&taken, b"new"));
        assert!(std::fs::metadata(format!("{taken}.tmp")).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn cache_header_needs_matching_device_and_declared_size() {
        let uuid = [7; 16];
        let mut h = [0; 32];
        for (i, x) in [32u32, 1, 17, 42].into_iter().enumerate() {
            h[i * 4..i * 4 + 4].copy_from_slice(&x.to_le_bytes());
        }
        h[16..].copy_from_slice(&uuid);
        let matches = |h: &[u8; 32], n| {
            // SAFETY: discovery supplies exactly these two fixed-size buffers.
            unsafe { pn_pso_cache_matches(h.as_ptr(), n, 17, 42, uuid.as_ptr()) }
        };
        assert!(matches(&h, 33));
        for n in [0, 31, 32] {
            assert!(!matches(&h, n));
        }
        for i in [4, 8, 12, 16, 31] {
            let mut wrong = h;
            wrong[i] ^= 1;
            assert!(!matches(&wrong, 40));
        }
        for len in [0u32, 31, 41, u32::MAX] {
            h[..4].copy_from_slice(&len.to_le_bytes());
            assert!(!matches(&h, 40));
        }
    }

    #[test]
    fn a_cache_file_counts_only_whole_and_of_this_driver() {
        let p = std::env::temp_dir().join(format!("pn-cache-file-{}", std::process::id()));
        let c = std::ffi::CString::new(p.to_str().unwrap()).unwrap();
        let uuid = [7u8; 16];
        let bytes = |limit, device| {
            // SAFETY: a NUL-terminated path and 16 bytes.
            unsafe { pn_pso_cache_file_bytes(c.as_ptr(), limit, 17, device, uuid.as_ptr()) }
        };
        assert_eq!(bytes(1000, 42), 0, "no file");
        let mut f: Vec<u8> = [32u32, 1, 17, 42].iter().flat_map(|x| x.to_le_bytes()).collect();
        f.extend(uuid);
        std::fs::write(&p, &f).unwrap();
        assert_eq!(bytes(1000, 42), 0, "a header alone holds no pipeline");
        f.extend([1; 8]);
        std::fs::write(&p, &f).unwrap();
        assert_eq!(bytes(1000, 42), 40);
        assert_eq!(bytes(40, 42), 0, "at the limit");
        assert_eq!(bytes(1000, 43), 0, "another device's");
        std::fs::write(&p, &f[..20]).unwrap();
        assert_eq!(bytes(1000, 42), 0, "short");
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn shard_names_match_writer_without_aliases() {
        for i in 0..256 {
            let suffix = std::ffi::CString::new(format!(".s{i:04}.bin")).unwrap();
            // SAFETY: live NUL-terminated suffix.
            assert_eq!(unsafe { pn_pso_shard_index(suffix.as_ptr(), 256) }, i);
        }
        for name in [
            c"",
            c".s1.bin",
            c".s00001.bin",
            c".s+001.bin",
            c".s0256.bin",
            c".s0001.bin.tmp",
            c".s000x.bin",
        ] {
            // SAFETY: static C strings.
            assert_eq!(unsafe { pn_pso_shard_index(name.as_ptr(), 256) }, -1);
        }
    }

    #[test]
    fn save_skips_bad_before_applying_keep_and_preserves_padding() {
        let mut data = Vec::new();
        for (id, bad, len) in [(1, 0, 0u32), (2, 1, 8), (3, 0, 3), (4, 0, 11), (5, 1, 0)] {
            let start = data.len();
            data.resize(start + 48 + (len as usize).next_multiple_of(8), id);
            data[start + 1] = bad;
            data[start + 4..start + 8].copy_from_slice(&len.to_le_bytes());
        }
        for (keep, expected, n) in [
            (0, [&data[..48], &data[104..224]].concat(), 3),
            (1, data[160..224].to_vec(), 1),
            (2, data[104..224].to_vec(), 2),
        ] {
            let mut out = vec![0u8; data.len()];
            let (mut bytes, mut count) = (0, 0);
            // SAFETY: separate equally sized buffers and writable outputs.
            assert!(unsafe {
                pn_pso_prewarm_save(
                    data.as_ptr(),
                    data.len(),
                    keep,
                    out.as_mut_ptr(),
                    &mut bytes,
                    &mut count,
                )
            });
            assert_eq!(count, n);
            assert_eq!(out[..bytes], expected);
        }
        let mut out = vec![std::mem::MaybeUninit::uninit(); data.len()];
        assert_eq!(retain_newest(&[], &mut out, 0), Some((0, 0)));
        assert_eq!(retain_newest(&data[224..], &mut out, 1), Some((0, 0)));
        for end in [1, 47, 103, 159, 223] {
            assert!(retain_newest(&data[..end], &mut out, 1).is_none());
        }
    }
}
