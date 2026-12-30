// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A picture as a PNG file, packed by the zlib the host links.

use std::ffi::{CStr, c_int, c_uint, c_ulong};
use std::path::Path;

unsafe extern "C" {
    fn compress2(
        to: *mut u8,
        room: *mut c_ulong,
        from: *const u8,
        n: c_ulong,
        level: c_int,
    ) -> c_int;
    safe fn compressBound(n: c_ulong) -> c_ulong;
    fn crc32(crc: c_ulong, bytes: *const u8, n: c_uint) -> c_ulong;
}

fn chunk(file: &mut Vec<u8>, kind: &[u8; 4], content: &[u8]) {
    file.extend((content.len() as u32).to_be_bytes());
    file.extend(kind);
    file.extend(content);
    // SAFETY: the bytes and their count.
    let crc = unsafe {
        let crc = crc32(0, kind.as_ptr(), 4);
        if content.is_empty() {
            crc
        } else {
            crc32(crc, content.as_ptr(), content.len() as c_uint)
        }
    };
    file.extend((crc as u32).to_be_bytes());
}

/// Writes rows of `kind` (2: RGB, 6: RGBA, 8 bits each), a filter byte before each row; false = not written.
fn write(path: &Path, rows: &[u8], [w, h]: [u32; 2], kind: u8, level: c_int) -> bool {
    let mut n = compressBound(rows.len() as c_ulong);
    let mut packed = vec![0; n as usize];
    // SAFETY: room for the worst case, and the rows.
    let done = unsafe {
        compress2(
            packed.as_mut_ptr(),
            &mut n,
            rows.as_ptr(),
            rows.len() as c_ulong,
            level,
        )
    };
    if done != 0 {
        return false;
    }
    let mut file = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut head = [0; 13];
    head[..4].copy_from_slice(&w.to_be_bytes());
    head[4..8].copy_from_slice(&h.to_be_bytes());
    head[8..10].copy_from_slice(&[8, kind]);
    chunk(&mut file, b"IHDR", &head);
    chunk(&mut file, b"IDAT", &packed[..n as usize]);
    chunk(&mut file, b"IEND", &[]);
    std::fs::write(path, file).is_ok()
}

/// RGBA rows as [`super::super::capture::pn_vkb_cap_picture`] makes them.
pub(super) fn rgba(path: &Path, rows: &[u8], size: [u32; 2]) -> bool {
    write(path, rows, size, 6, 1)
}

/// Rows of three bytes a pixel, for everyone to read.
pub(super) fn rgb(path: &Path, pixels: &[u8], size: [u32; 2], level: c_int) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let mut rows = Vec::with_capacity(pixels.len() + size[1] as usize);
    for row in pixels.chunks_exact(size[0] as usize * 3) {
        rows.push(0);
        rows.extend(row);
    }
    let written = write(path, &rows, size, 2, level);
    if written {
        let _ = std::fs::set_permissions(path, PermissionsExt::from_mode(0o644));
    }
    written
}

/// A path the C side names.
pub(super) fn path(name: &CStr) -> &Path {
    use std::os::unix::ffi::OsStrExt;
    Path::new(std::ffi::OsStr::from_bytes(name.to_bytes()))
}
